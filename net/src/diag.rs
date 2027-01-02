//! Lightweight, zero-dependency, privacy-preserving diagnostic logging shared across
//! `retty`, `retty-net`, and `retty-daemon`.
//!
//! Design principles:
//! - Strictly safe Rust (`#![forbid(unsafe_code)]` compatible).
//! - All messages are redacted and single-line normalized before reaching any sink or file.
//! - Zero disk I/O unless explicitly enabled via [`RollingFileWriter`].

use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Mutex, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_LOG_MESSAGE_BYTES: usize = 2048;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum LogLevel {
    Error = 1,
    #[default]
    Warn = 2,
    Info = 3,
    Debug = 4,
}

impl LogLevel {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Error => "ERROR",
            Self::Warn => "WARN",
            Self::Info => "INFO",
            Self::Debug => "DEBUG",
        }
    }

    pub fn from_str_lossy(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "error" | "err" => Some(Self::Error),
            "warn" | "warning" => Some(Self::Warn),
            "info" => Some(Self::Info),
            "debug" | "trace" | "1" | "true" | "yes" | "on" => Some(Self::Debug),
            _ => None,
        }
    }
}

pub type LogSink = fn(LogLevel, &'static str, &str);

const LEVEL_UNINIT: u8 = 0xFF;

static SINK_LEVEL: AtomicU8 = AtomicU8::new(LogLevel::Warn as u8);
static HAS_SINK: AtomicBool = AtomicBool::new(false);
static ENV_LEVEL: AtomicU8 = AtomicU8::new(LEVEL_UNINIT);
static ENV_STDERR: AtomicU8 = AtomicU8::new(LEVEL_UNINIT);
/// Cached effective maximum level for the lock-free `emit()` fast path:
/// - `LEVEL_UNINIT` (0xFF): not yet initialized (falls through to slow path once)
/// - `0`: no sink and no env logging enabled (drop everything in 1 atomic load)
/// - `1..=4`: active maximum `LogLevel`
static EFFECTIVE_MAX_LEVEL: AtomicU8 = AtomicU8::new(LEVEL_UNINIT);
static LEVEL_LOCK: Mutex<()> = Mutex::new(());
static SINK: RwLock<Option<LogSink>> = RwLock::new(None);

/// Parses `RETTY_LOG` / `RETTY_DEBUG` environment variables if explicitly configured.
pub fn parse_env_level() -> Option<LogLevel> {
    if let Ok(val) = std::env::var("RETTY_LOG") {
        let trimmed = val.trim();
        if !trimmed.is_empty() {
            if matches!(
                trimmed.to_ascii_lowercase().as_str(),
                "0" | "off" | "false" | "none"
            ) {
                return None;
            }
            return LogLevel::from_str_lossy(trimmed);
        }
    }
    if let Ok(val) = std::env::var("RETTY_DEBUG")
        && matches!(
            val.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on" | "debug"
        )
    {
        return Some(LogLevel::Debug);
    }
    None
}

fn recompute_effective_locked() -> u8 {
    let mut env_lvl = ENV_LEVEL.load(Ordering::Acquire);
    let mut env_stderr = ENV_STDERR.load(Ordering::Acquire);
    if env_lvl == LEVEL_UNINIT || env_stderr == LEVEL_UNINIT {
        env_lvl = parse_env_level().map_or(0, |l| l as u8);
        env_stderr = u8::from(std::env::var_os("RETTY_LOG_STDERR").is_some());
        ENV_LEVEL.store(env_lvl, Ordering::Release);
        ENV_STDERR.store(env_stderr, Ordering::Release);
    }
    let eff = if HAS_SINK.load(Ordering::Acquire) || env_lvl != 0 || env_stderr != 0 {
        SINK_LEVEL.load(Ordering::Acquire).max(env_lvl)
    } else {
        0
    };
    EFFECTIVE_MAX_LEVEL.store(eff, Ordering::Release);
    eff
}

/// Refreshes the cached `RETTY_LOG` / `RETTY_DEBUG` / `RETTY_LOG_STDERR` environment state.
/// Normally initialized lazily once per process; call this if environment variables are
/// updated dynamically at runtime.
pub fn refresh_env_cache() {
    let _guard = LEVEL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let env_lvl = parse_env_level().map_or(0, |l| l as u8);
    let env_stderr = u8::from(std::env::var_os("RETTY_LOG_STDERR").is_some());
    ENV_LEVEL.store(env_lvl, Ordering::Release);
    ENV_STDERR.store(env_stderr, Ordering::Release);
    let _ = recompute_effective_locked();
}

/// Returns `true` if a message at `level` would pass the current cached filter.
#[inline]
pub fn is_enabled(level: LogLevel) -> bool {
    let max = EFFECTIVE_MAX_LEVEL.load(Ordering::Acquire);
    if max != LEVEL_UNINIT {
        return (level as u8) <= max;
    }
    let _guard = LEVEL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    (level as u8) <= recompute_effective_locked()
}

/// Registers a global sink (e.g. desktop ring buffer or daemon file writer) and sets the
/// active level filter.
pub fn set_sink(sink: LogSink, level: LogLevel) {
    let _guard = LEVEL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if let Ok(mut guard) = SINK.write() {
        *guard = Some(sink);
    }
    HAS_SINK.store(true, Ordering::Release);
    SINK_LEVEL.store(level as u8, Ordering::Release);
    let _ = recompute_effective_locked();
}

/// Emits a redacted diagnostic message to the registered sink (or stderr when
/// `RETTY_LOG` / `RETTY_LOG_STDERR` is set and no sink is installed).
#[inline]
pub fn emit(level: LogLevel, component: &'static str, message: &str) {
    let max = EFFECTIVE_MAX_LEVEL.load(Ordering::Acquire);
    if max != LEVEL_UNINIT && (level as u8) > max {
        return;
    }
    emit_slow(level, component, message);
}

#[cold]
#[inline(never)]
fn emit_slow(level: LogLevel, component: &'static str, message: &str) {
    let max = {
        let cur = EFFECTIVE_MAX_LEVEL.load(Ordering::Acquire);
        if cur == LEVEL_UNINIT {
            let _guard = LEVEL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            recompute_effective_locked()
        } else {
            cur
        }
    };
    if (level as u8) > max {
        return;
    }
    let clean = redact_text(message);
    if clean.is_empty() {
        return;
    }
    let sink = SINK.read().ok().and_then(|guard| *guard);
    if let Some(sink) = sink {
        sink(level, component, &clean);
        return;
    }
    if ENV_LEVEL.load(Ordering::Acquire) != 0 || ENV_STDERR.load(Ordering::Acquire) != 0 {
        let ts = format_timestamp_utc_ms();
        eprintln!("[{ts}] [{}] [{component}] {clean}", level.as_str());
    }
}

pub fn warn(component: &'static str, message: impl AsRef<str>) {
    emit(LogLevel::Warn, component, message.as_ref());
}

pub fn info(component: &'static str, message: impl AsRef<str>) {
    emit(LogLevel::Info, component, message.as_ref());
}

/// Formats current UTC time as `YYYY-MM-DD HH:MM:SS.mmmZ` using integer calendar math.
pub fn format_timestamp_utc_ms() -> String {
    let dur = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    format_epoch_ms(dur.as_millis())
}

pub fn format_epoch_ms(epoch_ms: u128) -> String {
    let total_secs = (epoch_ms / 1000) as i64;
    let millis = (epoch_ms % 1000) as u32;
    let days = total_secs.div_euclid(86_400);
    let secs_of_day = total_secs.rem_euclid(86_400);
    let hour = secs_of_day / 3600;
    let minute = (secs_of_day % 3600) / 60;
    let second = secs_of_day % 60;
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

/// Howard Hinnant's civil-from-days algorithm (valid across all modern dates).
fn civil_from_days(days_since_unix_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_unix_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    (year, m as u32, d as u32)
}

fn is_sensitive_key(raw: &str) -> bool {
    let normalized = raw
        .trim_matches(|c: char| matches!(c, '\'' | '"' | '-' | '?' | '&' | '[' | ']'))
        .to_ascii_lowercase();
    if normalized.is_empty() {
        return false;
    }
    normalized
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|part| {
            matches!(
                part,
                "password"
                    | "passwd"
                    | "secret"
                    | "token"
                    | "apikey"
                    | "credential"
                    | "credentials"
                    | "authorization"
                    | "cookie"
                    | "passphrase"
            )
        })
        || normalized == "api_key"
        || normalized == "access_key"
        || normalized == "private_key"
}

fn mask_url_userinfo(segment: &str) -> String {
    let Some(scheme_end) = segment.find("://") else {
        return segment.to_owned();
    };
    let after_scheme = &segment[scheme_end + 3..];
    let authority_end = after_scheme
        .find(['/', '?', '#'])
        .unwrap_or(after_scheme.len());
    let authority = &after_scheme[..authority_end];
    let Some(at_pos) = authority.rfind('@') else {
        return segment.to_owned();
    };
    let userinfo = &authority[..at_pos];
    let mut out = String::with_capacity(segment.len());
    out.push_str(&segment[..scheme_end + 3]);
    if let Some(colon_pos) = userinfo.find(':') {
        out.push_str(&userinfo[..colon_pos + 1]);
    }
    out.push_str("••••••");
    out.push_str(&after_scheme[at_pos..]);
    out
}

fn redact_query_params(segment: &str) -> String {
    let Some(q_pos) = segment.find('?') else {
        return segment.to_owned();
    };
    let (prefix, query_and_frag) = segment.split_at(q_pos + 1);
    let (query, frag) = match query_and_frag.find('#') {
        Some(pos) => (&query_and_frag[..pos], &query_and_frag[pos..]),
        None => (query_and_frag, ""),
    };
    let mut out = String::with_capacity(segment.len());
    out.push_str(prefix);
    for (idx, pair) in query.split('&').enumerate() {
        if idx > 0 {
            out.push('&');
        }
        if let Some((key, _val)) = pair.split_once('=')
            && is_sensitive_key(key)
        {
            out.push_str(key);
            out.push_str("=••••••");
        } else {
            out.push_str(pair);
        }
    }
    out.push_str(frag);
    out
}

/// Normalizes whitespace/control characters, masks secret tokens/passwords/credentials,
/// and caps byte length so untrusted error strings cannot forge log lines or leak secrets.
pub fn redact_text(input: &str) -> String {
    let normalized: String = input
        .chars()
        .map(|c| {
            if matches!(c, '\r' | '\n' | '\t') {
                ' '
            } else if c.is_control() {
                '?'
            } else {
                c
            }
        })
        .collect();
    let mut out = String::with_capacity(normalized.len().min(MAX_LOG_MESSAGE_BYTES));
    let mut redact_next = false;
    let mut auth_header_next = false;
    let mut cookie_value_next = false;
    let mut first = true;
    for raw_token in normalized.split_whitespace() {
        if !first {
            out.push(' ');
        }
        first = false;
        if auth_header_next {
            auth_header_next = false;
            if matches!(
                raw_token.to_ascii_lowercase().as_str(),
                "bearer" | "basic" | "digest" | "token"
            ) {
                out.push_str(raw_token);
                redact_next = true;
                continue;
            }
            out.push_str("••••••");
            continue;
        }
        if cookie_value_next {
            if raw_token.ends_with(';') {
                out.push_str("••••••;");
                continue;
            }
            cookie_value_next = false;
            out.push_str("••••••");
            continue;
        }
        if raw_token.eq_ignore_ascii_case("bearer") {
            out.push_str(raw_token);
            redact_next = true;
            continue;
        }
        if redact_next {
            out.push_str("••••••");
            redact_next = false;
            continue;
        }
        let token = redact_query_params(&mask_url_userinfo(raw_token));
        if let Some(eq_pos) = token.find('=')
            && !token[..eq_pos].contains(['?', '/'])
            && is_sensitive_key(&token[..eq_pos])
        {
            out.push_str(&token[..=eq_pos]);
            out.push_str("••••••");
            continue;
        }
        if let Some(colon_pos) = token.find(':')
            && !token[..colon_pos].contains('/')
            && is_sensitive_key(&token[..colon_pos])
        {
            let key_lower = token[..colon_pos].to_ascii_lowercase();
            out.push_str(&token[..=colon_pos]);
            let rest = &token[colon_pos + 1..];
            if rest.is_empty() {
                if key_lower.contains("authorization") {
                    auth_header_next = true;
                } else if key_lower.contains("cookie") {
                    cookie_value_next = true;
                } else {
                    redact_next = true;
                }
            } else {
                out.push_str("••••••");
                if key_lower.contains("cookie") && rest.ends_with(';') {
                    cookie_value_next = true;
                }
            }
            continue;
        }
        out.push_str(&token);
    }
    if out.len() > MAX_LOG_MESSAGE_BYTES {
        let mut end = MAX_LOG_MESSAGE_BYTES;
        while end > 0 && !out.is_char_boundary(end) {
            end -= 1;
        }
        out.truncate(end);
        out.push('…');
    }
    out
}

/// Ensures `dir` exists as a private directory (`0o700` on Unix) without following symlinks.
pub fn ensure_private_log_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        match fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
        {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
        let meta = fs::symlink_metadata(dir)?;
        if !meta.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "log directory path is not a directory",
            ));
        }
    }
    #[cfg(not(unix))]
    {
        fs::create_dir_all(dir)?;
    }
    Ok(())
}

fn open_append_private(path: &Path) -> io::Result<(File, u64)> {
    if let Some(parent) = path.parent() {
        ensure_private_log_dir(parent)?;
    }
    if let Ok(meta) = fs::symlink_metadata(path)
        && meta.file_type().is_symlink()
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "refusing to write log through symlink",
        ));
    }
    let mut opts = OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let file = opts.open(path)?;
    let size = file.metadata().map(|m| m.len()).unwrap_or(0);
    Ok((file, size))
}

/// Bounded single-backup rolling text log writer (`<name>.log` + `<name>.log.1`).
pub struct RollingFileWriter {
    path: PathBuf,
    backup_path: PathBuf,
    max_bytes: u64,
    written: u64,
    file: Option<File>,
}

impl RollingFileWriter {
    pub fn new(path: PathBuf, max_bytes: u64) -> Self {
        let mut backup = path.as_os_str().to_os_string();
        backup.push(".1");
        Self {
            path,
            backup_path: PathBuf::from(backup),
            max_bytes: max_bytes.max(16 * 1024),
            written: 0,
            file: None,
        }
    }

    pub fn write_line(&mut self, line: &str) -> io::Result<()> {
        if self.file.is_none() {
            let (file, size) = open_append_private(&self.path)?;
            self.written = size;
            self.file = Some(file);
        }
        if self.written >= self.max_bytes {
            self.rotate()?;
        }
        let file = match self.file.as_mut() {
            Some(f) => f,
            None => return Err(io::Error::other("log file closed")),
        };
        let mut buf = Vec::with_capacity(line.len() + 1);
        buf.extend_from_slice(line.as_bytes());
        buf.push(b'\n');
        file.write_all(&buf)?;
        let _ = file.flush();
        self.written = self.written.saturating_add(buf.len() as u64);
        Ok(())
    }

    fn rotate(&mut self) -> io::Result<()> {
        drop(self.file.take());
        if let Ok(meta) = fs::symlink_metadata(&self.backup_path)
            && meta.file_type().is_symlink()
        {
            let _ = fs::remove_file(&self.backup_path);
        }
        if self.path.exists() && fs::rename(&self.path, &self.backup_path).is_err() {
            let _ = fs::remove_file(&self.path);
        }
        let (file, size) = open_append_private(&self.path)?;
        self.written = size;
        self.file = Some(file);
        Ok(())
    }
}

/// Reads up to the last `max_lines` lines from a UTF-8 (lossy) log file safely.
pub fn read_tail_lines(path: &Path, max_lines: usize) -> Vec<String> {
    if max_lines == 0 {
        return Vec::new();
    }
    let Ok(file) = File::open(path) else {
        return Vec::new();
    };
    let mut ring = VecDeque::with_capacity(max_lines.min(256));
    let mut reader = BufReader::new(file);
    let mut raw = Vec::new();
    loop {
        raw.clear();
        match reader.read_until(b'\n', &mut raw) {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                while matches!(raw.last(), Some(b'\n' | b'\r')) {
                    raw.pop();
                }
                if ring.len() == max_lines {
                    ring.pop_front();
                }
                ring.push_back(String::from_utf8_lossy(&raw).into_owned());
            }
        }
    }
    ring.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redact_masks_secrets_urls_headers_and_control_chars() {
        let raw = "auth failed\nfor https://alice:s3cr3t@relay.example/path?token=tok123&mode=1 https://ghp_rawtoken@github.com\r\nAuthorization: Bearer abc.def.ghi Authorization: Basic dXNlcjpwYXNz Cookie: a=1; b=2 PASSWORD=hunter2";
        let redacted = redact_text(raw);
        assert!(!redacted.contains('\n'));
        assert!(!redacted.contains('\r'));
        assert!(!redacted.contains("s3cr3t"));
        assert!(!redacted.contains("tok123"));
        assert!(!redacted.contains("ghp_rawtoken"));
        assert!(!redacted.contains("abc.def.ghi"));
        assert!(!redacted.contains("dXNlcjpwYXNz"));
        assert!(!redacted.contains("a=1"));
        assert!(!redacted.contains("b=2"));
        assert!(!redacted.contains("hunter2"));
        assert!(redacted.contains("https://alice:••••••@relay.example/path?token=••••••&mode=1"));
        assert!(redacted.contains("https://••••••@github.com"));
        assert!(redacted.contains("Authorization: Basic ••••••"));
        assert!(redacted.contains("PASSWORD=••••••"));
    }

    #[test]
    fn rolling_file_writer_rotates_and_preserves_tail() {
        let dir = std::env::temp_dir().join(format!(
            "retty-net-diag-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let path = dir.join("logs").join("test.log");
        let mut writer = RollingFileWriter::new(path.clone(), 16 * 1024);
        let payload = "x".repeat(1024);
        for i in 0..20 {
            writer.write_line(&format!("line-{i} {payload}")).unwrap();
        }
        assert!(path.exists());
        assert!(dir.join("logs").join("test.log.1").exists());
        let tail = read_tail_lines(&path, 3);
        assert!(!tail.is_empty());
        assert!(tail.last().unwrap().starts_with("line-19 "));
        assert!(read_tail_lines(&path, 0).is_empty());
        // Invalid UTF-8 bytes earlier in the file must not truncate the tail.
        let bad_utf8 = dir.join("logs").join("bad.log");
        fs::write(&bad_utf8, b"bad \xff\xfe bytes\nfinal valid tail\n").unwrap();
        assert_eq!(read_tail_lines(&bad_utf8, 1), vec!["final valid tail"]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn format_epoch_ms_produces_utc_iso_timestamp() {
        assert_eq!(format_epoch_ms(0), "1970-01-01 00:00:00.000Z");
        assert_eq!(
            format_epoch_ms(1_735_516_800_123),
            "2024-12-30 00:00:00.123Z"
        );
    }

    #[test]
    fn emit_fast_path_filters_levels_and_dispatches_to_sink() {
        use std::sync::atomic::AtomicUsize;

        static SINK_HITS: AtomicUsize = AtomicUsize::new(0);
        fn test_sink(_level: LogLevel, component: &'static str, _msg: &str) {
            if component == "test.diag.fastpath" {
                SINK_HITS.fetch_add(1, Ordering::Relaxed);
            }
        }

        struct RestoreDiag;
        impl Drop for RestoreDiag {
            fn drop(&mut self) {
                let _guard = LEVEL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
                if let Ok(mut guard) = SINK.write() {
                    *guard = None;
                }
                HAS_SINK.store(false, Ordering::Release);
                SINK_LEVEL.store(LogLevel::Warn as u8, Ordering::Release);
                let _ = recompute_effective_locked();
            }
        }
        let _restore = RestoreDiag;

        SINK_HITS.store(0, Ordering::Relaxed);
        refresh_env_cache();
        set_sink(test_sink, LogLevel::Warn);

        if parse_env_level().is_none() {
            assert!(!is_enabled(LogLevel::Debug));
            assert!(!is_enabled(LogLevel::Info));
            assert!(is_enabled(LogLevel::Warn));
            assert!(is_enabled(LogLevel::Error));

            emit(LogLevel::Debug, "test.diag.fastpath", "dropped debug");
            emit(LogLevel::Info, "test.diag.fastpath", "dropped info");
            assert_eq!(SINK_HITS.load(Ordering::Relaxed), 0);
        }

        emit(LogLevel::Warn, "test.diag.fastpath", "kept warn");
        emit(LogLevel::Error, "test.diag.fastpath", "kept error");
        assert_eq!(SINK_HITS.load(Ordering::Relaxed), 2);

        // Raising sink level to Debug immediately enables Debug on the cached atomic.
        set_sink(test_sink, LogLevel::Debug);
        assert!(is_enabled(LogLevel::Debug));
        emit(LogLevel::Debug, "test.diag.fastpath", "now kept debug");
        assert_eq!(SINK_HITS.load(Ordering::Relaxed), 3);
    }
}
